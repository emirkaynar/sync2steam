#[cfg(windows)]
use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::{Context, Window};
#[cfg(windows)]
use gpui_kit::{component::WindowExt, px};
use sync2steam_core::StoreProductId;
#[cfg(windows)]
use sync2steam_steam::ArtworkSlot;

use crate::desktop::Desktop;

impl Desktop {
    pub(crate) fn game_artwork_refreshes_steam(&self, id: &StoreProductId) -> bool {
        cfg!(windows)
            && !self.pending_recovery
            && self.target_error.is_none()
            && self.valid_account().is_some()
            && self.library.added_to_steam(id) == Some(true)
    }

    pub(crate) fn game_refresh_artwork(
        &mut self,
        id: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(windows))]
        let _ = (id, window, cx);
        #[cfg(windows)]
        {
            let (Some(workspace), Some(title)) = (self.workspace(), self.game_artwork_title(id))
            else {
                return;
            };
            if self.is_busy() {
                return;
            }
            let account = self
                .valid_account()
                .filter(|_| self.game_artwork_refreshes_steam(id));
            let settings = self.settings.clone();
            let id = id.clone();
            self.stop_cached_art_refresh(cx);
            self.library_job(
                "Refreshing artwork…",
                "Couldn’t refresh artwork",
                move || {
                    let (updated, unavailable) = workspace.refresh_game_artwork(&settings, &id, &title)?;
                    let local_count = updated.len();
                    let expected: BTreeMap<_, _> = updated.into_iter()
                        .filter(|choice| choice.slot != ArtworkSlot::Icon)
                        .map(|choice| ((id.clone(), choice.slot), choice.path))
                        .collect();
                    let slots: BTreeSet<_> = expected.keys().map(|(_, slot)| *slot).collect();
                    let (steam, steam_failed, recovery) = match account {
                        None => ("local refresh only".into(), false, false),
                        Some(_) if slots.is_empty() => ("no assets to publish".into(), false, false),
                        Some(account) => {
                            let result = workspace.publish_artwork(
                                &settings, account, &BTreeMap::from([(id, slots)]),
                                false, &expected, |_, _| {},
                            );
                            let recovery = workspace.pending_recovery(&settings, account).unwrap_or(false);
                            match result {
                                Ok(outcome) if outcome.warnings.is_empty() =>
                                    (format!("{} updated", outcome.updated), false, recovery),
                                Ok(outcome) => (format!("{} updated · {}", outcome.updated, outcome.warnings.join(" · ")), true, recovery),
                                Err(error) => (error, true, recovery),
                            }
                        }
                    };
                    Ok((format!("Local artwork — {local_count} refreshed, {unavailable} unavailable. Steam — {steam}."), unavailable > 0 || steam_failed, recovery))
                },
                |this, result, window, cx| {
                    this.reset_library_art();
                    this.reload_details_artwork(window, cx);
                    match result {
                        Ok((message, issue, recovery)) => {
                            this.pending_recovery |= recovery;
                            this.footer.report(message, issue);
                        }
                        Err(error) => this.footer.report(format!("Local refresh failed · {error} Steam was skipped."), true),
                    }
                },
                window,
                cx,
            );
        }
    }

    pub(crate) fn game_clear_artwork(
        &mut self,
        id: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(windows))]
        let _ = (id, window, cx);
        #[cfg(windows)]
        {
            let (Some(workspace), Some(title)) = (
                self.workspace(),
                self.game_artwork_product(id)
                    .map(|game| self.library.display_title(game).to_owned()),
            ) else {
                return;
            };
            if self.is_busy() {
                return;
            }
            use gpui_kit::component::button::ButtonVariant;

            let view = cx.entity().downgrade();
            let id = id.clone();
            let profile = self.settings.steam_profile;
            let steam_root = self.settings.steam_root.clone();
            window.open_alert_dialog(cx, move |dialog, _, _| {
                let (view, workspace, id, steam_root) = (view.clone(), workspace.clone(), id.clone(), steam_root.clone());
                dialog
                    .title(format!("Delete cached artwork for {title}?"))
                    .centered()
                    .width(px(460.))
                    .description("Delete this game’s automatic selections, thumbnails and unused originals from the local Sync2Steam cache. This affects all Steam profiles using this cache. Manual pins, shared files, pending Steam inputs and published Steam artwork are kept. Automatic downloads for this game pause until you refresh or make a new choice.")
                    .confirm()
                    .ok_text("Delete cached artwork")
                    .ok_variant(ButtonVariant::Danger)
                    .on_ok(move |_, window, cx| {
                        let (workspace, id) = (workspace.clone(), id.clone());
                        let _ = view.update(cx, |this, cx| {
                            if this.settings.steam_profile != profile
                                || this.settings.steam_root != steam_root
                                || this.game_artwork_title(&id).is_none()
                                || this.is_busy()
                            {
                                return;
                            }
                            this.stop_cached_art_refresh(cx);
                            this.library_job(
                                "Deleting cached artwork…",
                                "Couldn’t delete cached artwork",
                                move || workspace.delete_game_cached_artwork(&id),
                                |this, result, window, cx| {
                                    this.reset_library_art();
                                    this.reload_details_artwork(window, cx);
                                    match result {
                                        Ok(result) if result.failures == 0 => this.footer.report(
                                            format!("Cached artwork deleted · {} files removed. Automatic downloads paused.", result.files), false),
                                        Ok(result) => this.footer.report(
                                            format!("Cached artwork partly deleted · {} files removed, {} could not be removed. Automatic downloads paused.", result.files, result.failures), true),
                                        Err(error) => this.footer.report(format!("Couldn’t delete cached artwork · {error}"), true),
                                    }
                                },
                                window,
                                cx,
                            );
                        });
                        true
                    })
            });
        }
    }

    #[cfg(windows)]
    fn game_artwork_title(&self, id: &StoreProductId) -> Option<String> {
        self.game_artwork_product(id)
            .map(|game| game.title.to_string())
    }

    #[cfg(windows)]
    fn game_artwork_product(&self, id: &StoreProductId) -> Option<&sync2steam_core::Product> {
        self.snapshot
            .as_ref()?
            .products
            .iter()
            .find(|game| &game.id == id)
    }
}
