use sync2steam_core::StoreProductId;
use sync2steam_stores::{
    epic::{EpicId, Handoff},
    gog,
    xbox::XboxAction,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO, MessageBoxW,
};

use super::{PreparedLaunch, launch_product, prepare_launch};
use crate::{
    epic_source::EpicSource, gog_source, library::copies::Candidate, platform, settings::Settings,
    workspace::Workspace,
};

pub(super) enum Action {
    Gog(gog_source::Action),
    Epic(PreparedLaunch),
    Xbox(XboxAction),
    Cancelled,
}

impl Workspace {
    pub(super) fn resolve_linked_launch(
        &self,
        token: &str,
        original: &StoreProductId,
        settings: &Result<Option<Settings>, String>,
    ) -> Result<Option<Action>, String> {
        if !self.root.join("library-profiles").is_dir() {
            return Ok(None);
        }
        let (Some(root), Some(profile)) = (platform::steam_root(), platform::active_steam_user())
        else {
            return Ok(None);
        };
        let target = Settings {
            steam_root: root,
            ..Settings::default()
        };
        let preferences = self.copy_preferences(&target, profile)?;
        let Some(link) = preferences.links.get(original.as_str()) else {
            return Ok(None);
        };
        let Some(session) =
            platform::live_session::LiveSteamSession::open(&target.steam_root, profile)
                .map_err(|_| "Couldn’t verify the Steam profile for this linked game.")?
        else {
            return Ok(None);
        };
        let managed = self.managed(&target, profile)?;
        if !managed
            .iter()
            .any(|shortcut| shortcut.source_id == original.as_str() && shortcut.token == token)
            || managed
                .iter()
                .any(|shortcut| link.contains_alternate(&shortcut.source_id))
        {
            return Ok(None);
        }
        let products = link
            .members(original.as_str())
            .map(|id| launch_product(id).ok_or("The linked copy is invalid."))
            .collect::<Result<Vec<_>, _>>()?;
        let settings = settings
            .as_ref()
            .map_err(Clone::clone)?
            .clone()
            .unwrap_or_default();
        let verify_selection = || {
            session
                .verify()
                .map_err(|_| "Steam changed profiles while choosing a copy.")?;
            if self.copy_preferences(&target, profile)? != preferences {
                return Err("Copy preferences changed. Press Play again.".into());
            }
            Ok::<(), String>(())
        };
        let candidates = products
            .iter()
            .map(|product| resolve(product, &settings))
            .collect::<Vec<_>>();
        verify_selection()?;
        if let Some(pin) = link.pin.as_deref() {
            let mut alternatives = candidates;
            if let Some(index) = alternatives.iter().position(|copy| copy.id == pin)
                && let Some(action) = alternatives.swap_remove(index).action
            {
                return Ok(Some(action));
            }
            let preferred = name(pin);
            let alternate = preferences.preferred(alternatives);
            let Some(alternate) = alternate else {
                return Err(format!(
                    "The preferred {preferred} copy is unavailable. Open its store or change the preferred copy in Sync2Steam."
                ));
            };
            if confirm_alternate(
                preferred,
                alternate.action.as_ref().expect("available copy"),
            ) {
                let selected = products
                    .iter()
                    .find(|product| product.as_str() == alternate.id)
                    .ok_or("The alternate copy changed. Press Play again.")?;
                let latest = resolve(selected, &settings);
                verify_selection()?;
                return latest
                    .action
                    .filter(|_| latest.installed == alternate.installed)
                    .map(Some)
                    .ok_or_else(|| "The alternate copy changed. Press Play again.".into());
            }
            return Ok(Some(Action::Cancelled));
        }
        preferences.preferred(candidates).and_then(|copy| copy.action).map(Some)
            .ok_or_else(|| "None of the linked copies is ready to play or install. Check the linked stores, then retry.".into())
    }
}

fn resolve<'a>(product: &'a StoreProductId, settings: &Settings) -> Candidate<'a, Action> {
    let action = if let Some(id) = EpicId::parse(product.as_str()) {
        let source = EpicSource::for_settings(settings);
        let available = match source {
            EpicSource::Legacy(_) => platform::registered_legacy_epic_launcher().is_some(),
            EpicSource::Preview(_) => platform::preview_epic_launcher().is_some(),
            EpicSource::Unavailable => false,
        };
        available
            .then(|| prepare_launch(&source, &id, settings.close_epic_after_game))
            .filter(|prepared| !matches!(prepared.handoff, Handoff::Library))
            .map(Action::Epic)
    } else if product.store() == "xbox" {
        crate::xbox::action(settings, product)
            .ok()
            .map(Action::Xbox)
    } else {
        gog_source::resolve(product)
            .ok()
            .filter(|action| {
                matches!(action, gog_source::Action::Play(_)) || gog::galaxy_client().is_some()
            })
            .map(Action::Gog)
    };
    Candidate {
        id: product.as_str(),
        installed: action.as_ref().is_some_and(|action| {
            matches!(
                action,
                Action::Gog(gog_source::Action::Play(_) | gog_source::Action::GalaxyPlay(..))
                    | Action::Xbox(XboxAction::Activate(_))
                    | Action::Epic(PreparedLaunch {
                        handoff: Handoff::Launch(_),
                        ..
                    })
            )
        }),
        action,
    }
}

fn name(id: &str) -> &'static str {
    match id.split_once(':').map(|(store, _)| store) {
        Some("gog") => "GOG",
        Some("xbox") => "Xbox",
        _ => "Epic",
    }
}

fn confirm_alternate(preferred: &str, alternate: &Action) -> bool {
    let action = match alternate {
        Action::Gog(gog_source::Action::Install(_)) => "open the GOG installer",
        Action::Gog(_) => "play the GOG copy",
        Action::Epic(PreparedLaunch {
            handoff: Handoff::Installer(_),
            ..
        }) => "open the Epic installer",
        Action::Epic(_) => "play the Epic copy",
        Action::Xbox(XboxAction::Activate(_)) => "play the Xbox copy",
        Action::Xbox(XboxAction::Store(_)) => "open the Xbox copy in Microsoft Store",
        Action::Cancelled => return false,
    };
    let message: Vec<_> = format!(
        "Your preferred {preferred} copy is unavailable. Would you like to {action} this time?"
    )
    .encode_utf16()
    .chain([0])
    .collect();
    let title: Vec<_> = "Sync2Steam".encode_utf16().chain([0]).collect();
    // SAFETY: both UTF-16 strings remain alive and terminated for the modal call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) == IDYES
    }
}
