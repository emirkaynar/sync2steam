use gpui_kit::assets::IconName;
use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::component::{
    Disableable, Icon,
    button::{Button, ButtonVariants},
    input::Input,
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::{AppContext, Context, Div, Entity, FocusHandle, ParentElement, Styled, Window, div};
use sync2steam_core::{Product, StoreProductId};

use super::{
    copies::{CopyPreferences, StoreFirst, matching::candidates},
    view::store_name,
};
use crate::{
    desktop::shell::{Desktop, notice, quiet},
    settings::dialog::{setting_group, setting_row, setting_switch},
    steam_sync::parse_source_id,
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
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search the other store…"));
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
        let order = self.copy_editor.settings_draft.first;
        let ordering = div().flex().gap_2().children(
            [
                (StoreFirst::Gog, "GOG first"),
                (StoreFirst::Epic, "Epic first"),
            ]
            .map(|(first, label)| {
                let button = Button::new(label)
                    .label(label)
                    .toggled(order == first)
                    .disabled(disabled)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.copy_editor.settings_draft.first = first;
                        cx.notify();
                    }));
                if order == first {
                    button.primary()
                } else {
                    button.ghost()
                }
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
        let mut copies = vec![(current.id.as_str(), Some(current))];
        if let Some((anchor, linked)) = link {
            let other = if anchor == current.id.as_str() {
                linked.other.as_str()
            } else {
                anchor
            };
            copies.push((
                other,
                snapshot
                    .products
                    .iter()
                    .find(|item| item.id.as_str() == other),
            ));
        }
        copies.sort_unstable_by_key(|(id, _)| *id);
        let mut panel =
            div()
                .flex()
                .flex_col()
                .gap_2()
                .children(copies.iter().map(|(id, product)| {
                    let store = id.split_once(':').map_or("", |(store, _)| store);
                    let status = product.map_or_else(
                        || "Unavailable".to_owned(),
                        |game| game.installation.to_string(),
                    );
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(self.store_badge(store, cx))
                        .child(quiet(status, cx))
                }));
        if let Some(error) = &self.copy_editor.load_error {
            return Some(panel.child(notice(error.clone(), true, cx)));
        }
        if !matches!(current.id.store(), "epic" | "gog") || self.valid_account().is_none() {
            return Some(panel);
        }
        if let Some((anchor, link)) = link {
            if self
                .managed
                .iter()
                .any(|shortcut| shortcut.source_id == link.other)
            {
                panel = panel.child(quiet(
                    "Both copies are already in Steam. Remove one shortcut to share an entry.",
                    cx,
                ));
            }
            let pin = link.pin.clone();
            let choices = [None, Some(anchor.to_owned()), Some(link.other.clone())];
            let store_label =
                |id: &str| store_name(id.split_once(':').map_or("", |(store, _)| store)).to_owned();
            let label = pin
                .as_deref()
                .map_or_else(|| "Automatic".to_owned(), store_label);
            let menu_anchor = anchor.to_owned();
            let view = cx.entity().downgrade();
            let menu = Button::new("preferred-copy")
                .label(label)
                .accessibility_label("Preferred store")
                .child(Icon::new(IconName::ChevronDown).size(gpui_kit::px(12.)))
                .disabled(self.is_busy())
                .dropdown_menu(move |menu, _, cx| {
                    let Some(view) = view.upgrade() else {
                        return menu;
                    };
                    view.update(cx, |_, cx| {
                        choices.iter().cloned().fold(menu, |menu, choice| {
                            let label = choice
                                .as_deref()
                                .map_or_else(|| "Automatic".to_owned(), store_label);
                            let selected = choice == pin;
                            let anchor = menu_anchor.clone();
                            menu.item(PopupMenuItem::new(label).checked(selected).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.edit_copy_link(
                                        &anchor,
                                        CopyEdit::Pin(choice.clone()),
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                        })
                    })
                });
            let anchor = anchor.to_owned();
            panel = panel.child(setting_row("Preferred store", menu)).child(
                div().self_start().child(
                    Button::new("unlink-copies")
                        .label("Unlink copies")
                        .ghost()
                        .disabled(self.is_busy())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit_copy_link(&anchor, CopyEdit::Unlink, window, cx);
                        })),
                ),
            );
        } else {
            #[cfg(windows)]
            if self.added_to_steam(&current.id) == Some(true)
                && let Some(other) = snapshot.matching_copy(&current.id)
                && !preferences.kept_separate(current.id.as_str(), other.as_str())
                && self
                    .managed
                    .iter()
                    .any(|shortcut| shortcut.source_id == other.as_str())
            {
                panel = panel.child(quiet(
                    "Both copies already have Steam shortcuts. Remove one, then refresh to link them.",
                    cx,
                ));
            }
            let other_store = if current.id.store() == "epic" {
                "gog"
            } else {
                "epic"
            };
            let available = snapshot
                .products
                .iter()
                .any(|item| item.id.store() == other_store);
            if !available {
                return Some(panel);
            }
            if self.copy_editor.picking {
                let query = self.copy_editor.query.read(cx).value();
                let items = candidates(
                    current,
                    &query,
                    snapshot.products.iter().filter(|item| {
                        item.id.store() == other_store
                            && preferences.link_for(item.id.as_str()).is_none()
                            && (!query.trim().is_empty()
                                || !preferences
                                    .kept_separate(current.id.as_str(), item.id.as_str()))
                    }),
                );
                panel = panel
                    .child(quiet(
                        "Link copies of the same edition. Steam will show one shortcut.",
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
                    .children(items.into_iter().enumerate().map(|(index, item)| {
                        let first = current.id.clone();
                        let other = item.id.clone();
                        Button::new(("link-copy", index))
                            .label(format!("Link {}", item.title))
                            .disabled(self.is_busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.link_game_copies(&first, &other, window, cx);
                            }))
                    }))
                    .child(
                        Button::new("stop-copy-search")
                            .label("Cancel")
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.copy_editor.reset_picker();
                                window.focus(&this.copy_editor.link_focus, cx);
                                cx.notify();
                            })),
                    );
            } else {
                panel = panel.child(
                    Button::new("start-copy-search")
                        .label("Link a copy…")
                        .track_focus(&self.copy_editor.link_focus)
                        .ghost()
                        .disabled(self.is_busy())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.copy_editor.picking = true;
                            this.copy_editor.query.update(cx, |input, cx| {
                                input.set_value("", window, cx);
                                input.focus(window, cx);
                            });
                            cx.notify();
                        })),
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

    fn link_game_copies(
        &mut self,
        first: &StoreProductId,
        other: &StoreProductId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first_added = self.added_to_steam(first) == Some(true);
        let other_added = self.added_to_steam(other) == Some(true);
        if first_added && other_added {
            self.copy_editor.picker_error = Some(
                "Both copies are already in Steam. Remove one shortcut before linking.".into(),
            );
            cx.notify();
            return;
        }
        let (anchor, alternate) = if other_added {
            (other, first)
        } else {
            (first, other)
        };
        let mut replacement = self.library.copies.clone();
        if let Err(error) = replacement.link(anchor, alternate) {
            self.copy_editor.picker_error = Some(error);
            cx.notify();
            return;
        }
        self.apply_copy_edit(replacement, anchor.clone(), window, cx);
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
