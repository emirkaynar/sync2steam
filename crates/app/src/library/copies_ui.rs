use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::component::{Disableable, button::ButtonVariants, input::Input};
use gpui_kit::{
    AppContext, Context, Div, Entity, FocusHandle, ParentElement, Styled, Window, div, px,
};
use sync2steam_core::{Product, ProductEvidence, StoreProductId};

use super::{
    copies::{CopyPreferences, matching::candidates, preferred_product},
    view::store_name,
};
use crate::desktop::controls::button;
use crate::{
    desktop::{
        design::{CONTROL, GAP, Tokens},
        shell::{Desktop, notice, quiet},
    },
    settings::dialog::{setting_group, setting_switch},
    steam_sync::parse_source_id,
    title::presentation,
};

pub(crate) struct CopyEditor {
    pub(crate) settings_draft: CopyPreferences,
    pub(crate) load_error: Option<String>,
    picker_error: Option<String>,
    picking: bool,
    query: Entity<InputState>,
    link_focus: FocusHandle,
}

enum CopyEdit {
    Pin(Option<String>),
    Unlink,
}

impl CopyEditor {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search other stores…"));
        cx.subscribe_in(&query, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            settings_draft: CopyPreferences::default(),
            load_error: None,
            picker_error: None,
            picking: false,
            query,
            link_focus: cx.focus_handle(),
        }
    }

    pub(crate) fn load(
        &mut self,
        result: Result<CopyPreferences, String>,
        current: &mut CopyPreferences,
    ) {
        self.load_error = result.as_ref().err().cloned();
        *current = result.unwrap_or_default();
        self.settings_draft = current.clone();
        self.reset_picker();
    }

    pub(crate) fn reset_picker(&mut self) {
        self.picking = false;
        self.picker_error = None;
    }
}

impl Desktop {
    pub(crate) fn render_copy_preferences(&self, disabled: bool, cx: &Context<Self>) -> Div {
        let disabled =
            disabled || self.valid_account().is_none() || self.copy_editor.load_error.is_some();
        let order = self.copy_editor.settings_draft.store_order();
        let mut previous = None;
        let ordering = div().flex().flex_col().gap_1().children(
            order
                .into_iter()
                .enumerate()
                .filter(|(_, store)| self.settings_draft.xbox_enabled || store.store() != "xbox")
                .map(|(index, store)| {
                    let before = previous.replace(index);
                    let label = store_name(store.store());
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().child(label))
                        .children(before.map(|before| {
                            button(("copy-store-priority", index), cx)
                                .label("Move up")
                                .accessibility_label(format!("Move {label} up"))
                                .ghost()
                                .disabled(disabled)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let mut order = this.copy_editor.settings_draft.store_order();
                                    order.swap(index, before);
                                    this.copy_editor.settings_draft.set_store_order(order);
                                    cx.notify();
                                }))
                        }))
                }),
        );
        setting_group("Preferred copies", cx)
            .child(quiet(
                "Choose which store Steam uses for linked games in this profile.",
                cx,
            ))
            .child(ordering)
            .child(setting_switch(
                "copies-installed-first",
                "Prefer installed copies",
                self.copy_editor.settings_draft.prefer_installed,
                disabled,
                |view, value| view.copy_editor.settings_draft.prefer_installed = value,
                cx,
            ))
            .children(
                self.copy_editor
                    .load_error
                    .as_ref()
                    .map(|error| notice(error.clone(), true, cx)),
            )
            .children(
                self.valid_account()
                    .is_none()
                    .then(|| quiet("Choose a Steam profile to set a store order.", cx)),
            )
    }

    pub(crate) fn render_game_copies(&self, current: &Product, cx: &Context<Self>) -> Option<Div> {
        let snapshot = self.snapshot.as_ref()?;
        let preferences = &self.library.copies;
        let link = preferences.link_for(current.id.as_str());
        let mut copies = link.map_or_else(
            || vec![(current.id.as_str(), Some(current))],
            |(anchor, group)| {
                group
                    .members(anchor)
                    .map(|id| {
                        (
                            id,
                            snapshot.products.iter().find(|item| item.id.as_str() == id),
                        )
                    })
                    .collect()
            },
        );
        copies.sort_unstable_by_key(|(id, _)| *id);
        let tokens = Tokens::read(cx);
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .children(copies.iter().map(|(id, product)| {
                let store = product.map_or_else(
                    || id.split_once(':').map_or("", |(store, _)| store),
                    super::stores::badge_key,
                );
                let status = product.map_or_else(
                    || "Unavailable".to_owned(),
                    |game| game.installation.to_string(),
                );
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded(px(CONTROL))
                    .bg(tokens.pill)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(self.store_badge(store, cx))
                            .child(quiet(status, cx)),
                    )
                    .children(product.map(|game| div().child(presentation(&game.id, &game.title))))
                    .children(
                        product
                            .and_then(|game| match game.evidence {
                                ProductEvidence::XboxHistory => Some("Access unverified"),
                                ProductEvidence::GamePassCatalog => {
                                    Some("Subscription access unverified")
                                }
                                _ => None,
                            })
                            .map(|access| quiet(access, cx)),
                    )
            }));
        if let Some(error) = &self.copy_editor.load_error {
            return Some(panel.child(notice(error.clone(), true, cx)));
        }
        if !matches!(current.id.store(), "epic" | "gog" | "xbox") || self.valid_account().is_none()
        {
            return Some(panel);
        }
        let disabled = self.is_busy();
        if let Some((anchor, link)) = link {
            let separate_shortcuts = self
                .managed
                .iter()
                .any(|shortcut| link.contains_alternate(&shortcut.source_id));
            if separate_shortcuts {
                panel = panel.child(quiet(
                    "Copies in this group have separate Steam shortcuts. Remove alternate shortcuts to share an entry.",
                    cx,
                ));
            } else if let Some(preferred) = preferred_product(
                preferences,
                copies.iter().filter_map(|(_, product)| *product),
                link.pin.as_deref(),
            ) {
                let store = store_name(preferred.id.store());
                let action = match preferred.installation {
                    sync2steam_core::InstallationState::Installed => format!("Play via {store}"),
                    _ if preferred.id.store() == "xbox" => {
                        "Open the Xbox game in Microsoft Store".into()
                    }
                    _ => format!("Install via {store}"),
                };
                panel = panel.child(quiet(format!("{action} based on the library scan."), cx));
            } else if let Some(pin) = link.pin.as_deref() {
                let store = store_name(pin.split_once(':').map_or("", |(store, _)| store));
                panel = panel.child(quiet(
                    format!("The pinned {store} copy is unavailable in this scan."),
                    cx,
                ));
            }
            let choices =
                std::iter::once(None).chain(link.members(anchor).map(|id| Some(id.to_owned())));
            let heading = div()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child("Preferred store");
            let buttons = div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(choices.enumerate().map(|(index, choice)| {
                    let label = choice
                        .as_deref()
                        .map_or("Automatic", |id| {
                            store_name(id.split_once(':').map_or("", |(store, _)| store))
                        })
                        .to_owned();
                    let selected = choice == link.pin;
                    let anchor = anchor.to_owned();
                    let button = button(("preferred-copy", index), cx)
                        .min_h(px(28.))
                        .label(label.clone())
                        .accessibility_label(format!("Preferred store: {label}"))
                        .toggled(selected)
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit_copy_link(&anchor, CopyEdit::Pin(choice.clone()), window, cx);
                        }));
                    if selected {
                        button.primary()
                    } else {
                        button.ghost()
                    }
                }));
            let anchor = anchor.to_owned();
            panel = panel.child(heading).child(buttons).child(
                div().self_start().child(
                    button("unlink-copies", cx)
                        .min_h(px(28.))
                        .label("Unlink copies")
                        .ghost()
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit_copy_link(&anchor, CopyEdit::Unlink, window, cx);
                        })),
                ),
            );
        } else {
            #[cfg(windows)]
            if self.added_to_steam(&current.id) == Some(true)
                && snapshot.matching_copies(&current.id).any(|other| {
                    !preferences.kept_separate(current.id.as_str(), other.as_str())
                        && self
                            .managed
                            .iter()
                            .any(|shortcut| shortcut.source_id == other.as_str())
                })
            {
                panel = panel.child(quiet(
                    "Matching copies already have Steam shortcuts. Remove alternate shortcuts, then refresh to link them.",
                    cx,
                ));
            }
        }
        let available = |item: &Product| self.can_link_copy(&current.id, &item.id);
        if snapshot.products.iter().any(available) {
            if self.copy_editor.picking {
                let query = self.copy_editor.query.read(cx).value();
                let items = candidates(
                    current,
                    &query,
                    snapshot.products.iter().filter(|item| {
                        available(item)
                            && (!query.trim().is_empty()
                                || link.map_or_else(
                                    || {
                                        !preferences
                                            .kept_separate(current.id.as_str(), item.id.as_str())
                                    },
                                    |(anchor, group)| {
                                        group.members(anchor).all(|id| {
                                            !preferences.kept_separate(id, item.id.as_str())
                                        })
                                    },
                                ))
                    }),
                );
                panel = panel
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("Find another store copy"),
                            )
                            .child(
                                button("stop-copy-search", cx)
                                    .min_h(px(28.))
                                    .label("Cancel")
                                    .ghost()
                                    .disabled(disabled)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.copy_editor.reset_picker();
                                        window.focus(&this.copy_editor.link_focus, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(quiet(
                        "Link copies of the same edition to share one Steam shortcut.",
                        cx,
                    ))
                    .child(
                        Input::new(&self.copy_editor.query).aria_label("Search for another copy"),
                    )
                    .children(
                        items
                            .is_empty()
                            .then(|| quiet("No matching title. Try searching by name.", cx)),
                    )
                    .children(items.into_iter().map(|item| {
                        let first = current.id.clone();
                        let other = item.id.clone();
                        let title = presentation(&item.id, &item.title);
                        let label = format!("Link {title}");
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .p_2()
                            .rounded(px(CONTROL))
                            .bg(tokens.pill)
                            .child(div().min_w_0().child(title))
                            .child(self.store_badge(super::stores::badge_key(item), cx))
                            .child(
                                button(format!("link-copy-{}", item.id.as_str()), cx)
                                    .min_h(px(28.))
                                    .label("Link")
                                    .accessibility_label(label)
                                    .disabled(disabled)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.link_game_copies(&first, &other, window, cx);
                                    })),
                            )
                    }));
            } else {
                panel = panel.child(
                    div().self_start().child(
                        button("start-copy-search", cx)
                            .min_h(px(28.))
                            .label("Link another copy…")
                            .track_focus(&self.copy_editor.link_focus)
                            .ghost()
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_copy_search(window, cx);
                            })),
                    ),
                );
            }
        }
        Some(
            panel.children(
                self.copy_editor
                    .picker_error
                    .as_ref()
                    .map(|error| notice(error.clone(), true, cx)),
            ),
        )
    }

    pub(super) fn can_link_copy(&self, current: &StoreProductId, other: &StoreProductId) -> bool {
        let prefs = &self.library.copies;
        matches!(current.store(), "epic" | "gog" | "xbox")
            && matches!(other.store(), "epic" | "gog" | "xbox")
            && current.store() != other.store()
            && prefs.link_for(other.as_str()).is_none()
            && prefs
                .link_for(current.as_str())
                .is_none_or(|(anchor, group)| {
                    group.members(anchor).all(|id| {
                        id.split_once(':')
                            .is_some_and(|(store, _)| store != other.store())
                    })
                })
    }

    fn link_game_copies(
        &mut self,
        first: &StoreProductId,
        other: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self.library.copies.link_for(first.as_str());
        let first = existing
            .and_then(|(anchor, _)| parse_source_id(anchor).ok())
            .unwrap_or_else(|| first.clone());
        let first_added = self.added_to_steam(&first) == Some(true);
        let other_added = self.added_to_steam(other) == Some(true);
        if first_added && other_added {
            self.copy_editor.picker_error = Some(
                "Both copies have managed Steam shortcuts. Remove one shortcut before linking."
                    .into(),
            );
            cx.notify();
            return;
        }
        let mut replacement = self.library.copies.clone();
        if let Err(error) = replacement.link(&first, other) {
            self.copy_editor.picker_error = Some(error);
            cx.notify();
            return;
        }
        let anchor = if other_added {
            replacement.reanchor(first.as_str(), other.as_str());
            other
        } else {
            &first
        };
        self.apply_copy_edit(replacement, anchor.clone(), window, cx);
    }

    pub(super) fn game_copy_action(
        &mut self,
        id: &StoreProductId,
        unlink: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_game_details(id, window, cx);
        self.focus_details_stores(window, cx);
        if unlink {
            if let Some((anchor, _)) = self.library.copies.link_for(id.as_str()) {
                let anchor = anchor.to_owned();
                self.edit_copy_link(&anchor, CopyEdit::Unlink, window, cx);
            }
        } else {
            self.start_copy_search(window, cx);
        }
    }

    fn start_copy_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_editor.picking = true;
        self.copy_editor.query.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn edit_copy_link(
        &mut self,
        anchor: &str,
        edit: CopyEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut replacement = self.library.copies.clone();
        let Ok(anchor_id) = parse_source_id(anchor) else {
            return;
        };
        let Some(link) = replacement.links.get_mut(anchor) else {
            return;
        };
        match edit {
            CopyEdit::Pin(pin) => link.pin = pin,
            CopyEdit::Unlink => replacement.unlink(anchor),
        }
        self.apply_copy_edit(replacement, anchor_id, window, cx);
    }

    fn apply_copy_edit(
        &mut self,
        replacement: CopyPreferences,
        anchor: StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.valid_account() else {
            return;
        };
        let expected = self.library.copies.clone();
        if expected == replacement {
            return;
        }
        self.copy_editor.picker_error = None;
        #[cfg(target_arch = "wasm32")]
        if self.workspace.is_none() {
            self.accept_copy_edit(replacement, &anchor, window, cx);
            return;
        }
        let Some(workspace) = self.workspace() else {
            return;
        };
        let settings = self.settings.clone();
        self.job(
            "Saving linked copies…",
            move || workspace.save_copy_preferences(&settings, profile, &expected, replacement),
            move |this, result, window, cx| match result {
                Ok(saved) => this.accept_copy_edit(saved, &anchor, window, cx),
                Err(error) => this.copy_editor.picker_error = Some(error),
            },
            window,
            cx,
        );
    }

    fn accept_copy_edit(
        &mut self,
        saved: CopyPreferences,
        anchor: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.invalidate_preview();
        self.copy_editor.load(Ok(saved), &mut self.library.copies);
        self.update_library_projection(cx);
        if self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .products
                .iter()
                .any(|product| &product.id == anchor)
        }) {
            if self.library.focused.as_ref() != Some(anchor) {
                self.open_game_details(anchor, window, cx);
            }
            self.focus_details_stores(window, cx);
        }
    }
}
