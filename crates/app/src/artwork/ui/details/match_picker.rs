use std::{collections::BTreeMap, time::Duration};

use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::Input,
};
use gpui_kit::{AppContext, Context, Div, ParentElement, Styled, Window, div};

#[cfg(windows)]
use crate::artwork::publication_ui::ArtworkRequest;
use crate::{
    artwork::{ArtworkMatch, SLOTS},
    desktop::{
        Desktop,
        appearance::Palette,
        shell::{Page, live_status, notice, quiet},
    },
};

use super::read_selected;

impl Desktop {
    pub(super) fn search_provider(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.search_matches(Duration::ZERO, window, cx);
    }

    pub(super) fn search_matches(
        &mut self,
        delay: Duration,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        let query = self.artwork.query.read(cx).value().trim().to_owned();
        if !self.provider_available() {
            return;
        }
        self.artwork.match_search_revision = self.artwork.match_search_revision.wrapping_add(1);
        let revision = self.artwork.match_search_revision;
        self.artwork.matches.clear();
        self.artwork.searched = false;
        self.artwork.match_search_error = None;
        self.artwork.match_searching = !query.is_empty();
        if query.is_empty() {
            cx.notify();
            return;
        }
        let settings = self.settings.clone();
        let current = move |this: &Desktop| {
            this.artwork.matching && this.artwork.match_search_revision == revision
        };
        cx.spawn_in(window, async move |view, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            if !view
                .update_in(cx, |this, _, _| current(this))
                .unwrap_or(false)
            {
                return;
            }
            let result = cx
                .background_spawn(async move { workspace.search_artwork(&settings, &query) })
                .await;
            let _ = view.update_in(cx, |this, _, cx| {
                if current(this) {
                    this.artwork.match_searching = false;
                    this.artwork.searched = true;
                    match result {
                        Ok(matches) => this.artwork.matches = matches,
                        Err(error) => this.artwork.match_search_error = Some(error),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn attach_match(&mut self, game: ArtworkMatch, window: &Window, cx: &mut Context<Self>) {
        let (Some(workspace), Some(product)) = (self.workspace(), self.artwork.product.clone())
        else {
            return;
        };
        let settings = self.settings.clone();
        self.details_generation = self.details_generation.wrapping_add(1);
        let before: BTreeMap<_, _> = self
            .artwork
            .selected
            .iter()
            .map(|(&slot, artwork)| (slot, artwork.selection.path.clone()))
            .collect();
        let label = match_label(&game);
        let game_id = game.id;
        self.library_job(
            "Finding artwork for this match…",
            "Couldn’t save artwork",
            move || {
                workspace.remember_manual_artwork_match(&product, &game)?;
                let refresh = workspace
                    .select_automatic_artwork(&settings, &product, &game.name, &SLOTS, false);
                let artwork =
                    read_selected(workspace.display_artwork_status(&settings, &product)?)?;
                Ok((artwork, refresh.err()))
            },
            move |this, result, window, cx| {
                if let Some((artwork, warning)) = this.accept(result) {
                    this.artwork.game = Some((game_id, label));
                    this.artwork.matching = false;
                    this.artwork.changed_match_slots = artwork
                        .iter()
                        .filter(|&(slot, image)| {
                            image.selection.automatic
                                && before.get(slot) != Some(&image.selection.path)
                        })
                        .map(|(&slot, _)| slot)
                        .collect();
                    this.artwork.selected = artwork;
                    let message = if warning.is_some() {
                        "Artwork matched · Some images unavailable"
                    } else {
                        "Artwork match saved"
                    };
                    this.footer.report(message, warning.is_some());
                    this.artwork.details_error = warning;
                    this.reset_library_art();
                    window.focus(&this.details_focus, cx);
                }
            },
            window,
            cx,
        );
    }

    pub(super) fn match_controls(&self, cx: &Context<Self>) -> Div {
        let available = self.provider_available();
        let matched = self.artwork.game.as_ref().map(|(_, title)| title.as_str());
        let label = matched
            .map(|title| format!("{title} · SteamGridDB"))
            .unwrap_or_else(|| {
                if !available {
                    "SteamGridDB is offline or needs an API key".into()
                } else if self.artwork.details_loading {
                    "Checking SteamGridDB…".into()
                } else {
                    "No confident match".into()
                }
            });
        let mut group = div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .pt_3()
            .border_color(Palette::read(cx).line)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(div().font_semibold().child("Artwork match"))
                            .child(quiet(label, cx)),
                    )
                    .child(
                        Button::new("change-art-match")
                            .label(if available {
                                if matched.is_some() {
                                    "Change"
                                } else {
                                    "Find match"
                                }
                            } else {
                                "Settings"
                            })
                            .ghost()
                            .disabled(self.is_busy())
                            .track_focus(&self.artwork.settings_focus)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if available {
                                    this.artwork.matching = !this.artwork.matching;
                                    if this.artwork.matching {
                                        this.search_provider(window, cx);
                                        this.artwork
                                            .query
                                            .update(cx, |input, cx| input.focus(window, cx));
                                    }
                                    cx.notify();
                                } else {
                                    this.switch_page(Page::Settings, window, cx);
                                }
                            })),
                    ),
            );
        if available && self.artwork.matching {
            group = group
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(
                            Input::new(&self.artwork.query).aria_label("SteamGridDB game title"),
                        ))
                        .child(
                            Button::new("search-art-match")
                                .label("Search")
                                .icon(IconName::Search)
                                .disabled(self.is_busy())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.search_provider(window, cx)
                                })),
                        ),
                )
                .children(
                    self.artwork
                        .match_searching
                        .then(|| live_status("artwork-searching", "Searching SteamGridDB…", cx)),
                )
                .children(
                    self.artwork
                        .match_search_error
                        .as_ref()
                        .map(|error| notice(error.clone(), true, cx)),
                )
                .children(
                    (self.artwork.searched
                        && self.artwork.matches.is_empty()
                        && self.artwork.match_search_error.is_none())
                    .then(|| {
                        live_status(
                            "artwork-no-match",
                            "No matches. Try the base game title or a different spelling.",
                            cx,
                        )
                    }),
                )
                .children(self.artwork.matches.iter().map(|game| {
                    let chosen = game.clone();
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .p_2()
                        .rounded_md()
                        .bg(Palette::read(cx).raised)
                        .child(div().min_w_0().child(match_label(game)))
                        .child(
                            Button::new(("link-art-match", game.id as usize))
                                .label("Match game")
                                .small()
                                .accessibility_label(format!("Match {}", match_label(game)))
                                .disabled(self.is_busy())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.attach_match(chosen.clone(), window, cx);
                                })),
                        )
                }));
        }
        #[cfg(windows)]
        if self.artwork_product_managed() && !self.artwork.changed_match_slots.is_empty() {
            group = group.child(
                Button::new("publish-matched-artwork")
                    .label("Use updated artwork in Steam")
                    .primary()
                    .disabled(self.is_busy() || self.pending_recovery)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let Some(id) = this.artwork.product.clone() else {
                            return;
                        };
                        let choices =
                            this.artwork
                                .changed_match_slots
                                .iter()
                                .filter_map(|&slot| {
                                    this.artwork.selected.get(&slot).map(|image| {
                                        ((id.clone(), slot), image.selection.path.clone())
                                    })
                                })
                                .collect();
                        this.publish_artwork(ArtworkRequest::Matched { choices }, window, cx);
                    })),
            );
        }
        group
    }
}

pub(super) fn match_label(game: &ArtworkMatch) -> String {
    game.year.map_or_else(
        || game.name.clone(),
        |year| format!("{} ({year})", game.name),
    )
}
