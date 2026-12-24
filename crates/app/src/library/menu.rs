use super::session::LibrarySnapshot;
use crate::desktop::{
    Desktop,
    design::{Surface, Tokens},
    shell::{Page, Palette},
};
use gpui_kit::{
    AnyElement, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, Pixels, Point, Role, StatefulInteractiveElement, Styled, Window, anchored,
    assets::IconName, component::Icon, deferred, div, prelude::FluentBuilder, px,
};
use std::{path::PathBuf, sync::Arc};
use sync2steam_core::StoreProductId;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Toggle,
    Rename,
    Hide,
    Artwork,
    Stores,
    Refresh,
    Badges,
    Clear,
    Link,
    Unlink,
    Back,
}
use Action::*;
struct Item(Action, IconName, &'static str, &'static str, bool);

pub(crate) struct GameMenu {
    id: StoreProductId,
    root: PathBuf,
    account: Option<u32>,
    snapshot: Arc<LibrarySnapshot>,
    position: Point<Pixels>,
    focus: FocusHandle,
    trigger: FocusHandle,
    group: Option<Action>,
    index: usize,
}

impl GameMenu {
    #[cfg(all(windows, test, debug_assertions))]
    pub(crate) fn fixture_target(&self) -> &StoreProductId {
        &self.id
    }
}

impl Desktop {
    pub(crate) fn open_game_menu(
        &mut self,
        id: &StoreProductId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() || self.page != Page::Library {
            return;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let trigger = if self.details_focus.contains_focused(window, cx)
            && self.library.focused.as_ref() == Some(id)
        {
            window
                .focused(cx)
                .unwrap_or_else(|| self.details_focus.clone())
        } else {
            self.library_results_focus.clone()
        };
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.game_menu = Some(GameMenu {
            id: id.clone(),
            root: self.settings.steam_root.clone(),
            account: self.valid_account(),
            snapshot,
            position,
            focus,
            trigger,
            group: None,
            index: 0,
        });
        self.select_menu_item(None);
        cx.notify();
    }

    fn select_menu_item(&mut self, preferred: Option<Action>) {
        let Some(menu) = &self.game_menu else { return };
        let items = self.menu_items(menu);
        let index = items
            .iter()
            .position(|i| i.4 && Some(i.0) == preferred)
            .or_else(|| items.iter().position(|i| i.4 && i.0 != Back))
            .unwrap_or(0);
        if let Some(menu) = &mut self.game_menu {
            menu.index = index;
        }
    }

    fn menu_items(&self, menu: &GameMenu) -> Vec<Item> {
        let id = &menu.id;
        let profile = menu.account.is_some();
        let linked = self.library.copies.link_for(id.as_str()).is_some();
        let hidden = self.game_is_hidden(id);
        let managed = self.added_to_steam(id);
        let checked = self.library.checked(id);
        let back = Item(Back, IconName::ChevronLeft, "Back", "Esc", true);
        match menu.group {
            Some(Artwork) => {
                let available = cfg!(windows) && self.workspace.is_some();
                let mut items = vec![
                    back,
                    Item(
                        Refresh,
                        IconName::RefreshCw,
                        if self.game_artwork_refreshes_steam(id) {
                            "Refresh artwork in Steam"
                        } else {
                            "Refresh artwork"
                        },
                        "R",
                        available && !self.settings.offline_artwork,
                    ),
                    Item(
                        Clear,
                        IconName::Trash,
                        "Delete cached artwork…",
                        "D",
                        available,
                    ),
                ];
                let hidden = self.game_badges_hidden(id);
                if profile && (managed == Some(true) || hidden) {
                    items.insert(
                        2,
                        Item(
                            Badges,
                            IconName::Tags,
                            if hidden {
                                "Show badges for this game"
                            } else {
                                "Hide badges for this game"
                            },
                            "B",
                            true,
                        ),
                    );
                }
                items
            }
            Some(Stores) => {
                let other = if id.store() == "epic" { "gog" } else { "epic" };
                let enabled = profile
                    && self.copy_editor.load_error.is_none()
                    && matches!(id.store(), "epic" | "gog");
                vec![
                    back,
                    Item(
                        Link,
                        IconName::Link,
                        "Link copies…",
                        "L",
                        enabled
                            && !linked
                            && menu.snapshot.products.iter().any(|p| p.id.store() == other),
                    ),
                    Item(
                        Unlink,
                        IconName::Unlink,
                        "Unlink copies",
                        "U",
                        enabled && linked,
                    ),
                ]
            }
            _ => vec![
                Item(
                    Toggle,
                    if checked {
                        IconName::Minus
                    } else {
                        IconName::Plus
                    },
                    match (managed, checked) {
                        (Some(true), true) => "Remove from Steam",
                        (Some(false), false) => "Add to Steam",
                        (Some(true), false) => "Undo removal",
                        (Some(false), true) => "Undo addition",
                        _ => "Status unavailable",
                    },
                    "Space",
                    managed.is_some(),
                ),
                Item(
                    Rename,
                    IconName::Pencil,
                    "Rename",
                    "F2",
                    !self.rename_disabled(),
                ),
                Item(
                    Hide,
                    if hidden {
                        IconName::Eye
                    } else {
                        IconName::EyeOff
                    },
                    if hidden { "Unhide" } else { "Hide" },
                    "Ctrl+H",
                    profile,
                ),
                Item(Artwork, IconName::Image, "Artwork", "A", true),
                Item(Stores, IconName::Store, "Stores", "S", true),
            ],
        }
    }
    fn dismiss_game_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.game_menu.take() {
            window.focus(&menu.trigger, cx);
            cx.notify();
        }
    }
    fn menu_valid(&self, m: &GameMenu) -> bool {
        !self.is_busy()
            && self.page == Page::Library
            && m.root == self.settings.steam_root
            && m.account == self.valid_account()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| Arc::ptr_eq(snapshot, &m.snapshot))
    }
    fn run_menu_item(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = &self.game_menu else { return };
        if !self.menu_valid(m) {
            self.dismiss_game_menu(window, cx);
            return;
        }
        if !self.menu_items(m).iter().any(|i| i.0 == action && i.4) {
            return;
        }
        let id = m.id.clone();
        if matches!(action, Artwork | Stores | Back) {
            let previous = m.group;
            if let Some(menu) = &mut self.game_menu {
                menu.group = (action != Back).then_some(action);
            }
            self.select_menu_item(previous);
            cx.notify();
            return;
        }
        self.dismiss_game_menu(window, cx);
        match action {
            Toggle => self.toggle_result(&id, window, cx),
            Hide => self.game_toggle_hidden(&id, window, cx),
            Rename => self.begin_rename(&id, window, cx),
            Link | Unlink => self.game_copy_action(&id, action == Unlink, window, cx),
            Refresh => self.game_refresh_artwork(&id, window, cx),
            Badges => self.toggle_game_badges(id, window, cx),
            Clear => self.game_clear_artwork(&id, window, cx),
            _ => {}
        }
    }
    fn game_menu_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &self.game_menu else { return };
        window.prevent_default();
        cx.stop_propagation();
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let items = self.menu_items(menu);
        if mods.modified() {
            if !event.is_held
                && mods.control
                && !mods.shift
                && !mods.alt
                && !mods.platform
                && key == "h"
            {
                self.run_menu_item(Hide, window, cx)
            }
            return;
        }
        if matches!(key, "up" | "down") {
            let n = items.len();
            let step = if key == "down" { 1 } else { n - 1 };
            if let Some(i) = (1..=n)
                .map(|d| (menu.index + step * d) % n)
                .find(|i| items[*i].4)
            {
                self.game_menu.as_mut().unwrap().index = i;
                cx.notify();
            }
            return;
        }
        if event.is_held {
            return;
        }
        let current = items[menu.index].0;
        let action = match key {
            "escape" | "left" if menu.group.is_some() => Back,
            "escape" | "tab" => return self.dismiss_game_menu(window, cx),
            "right" if matches!(current, Artwork | Stores) => current,
            "enter" | "space" => current,
            _ => {
                let Some(item) = items.iter().find(|item| item.3.eq_ignore_ascii_case(key)) else {
                    return;
                };
                item.0
            }
        };
        self.run_menu_item(action, window, cx)
    }
    pub(crate) fn render_game_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let m = self.game_menu.as_ref()?;
        if !self.menu_valid(m) || !m.focus.is_focused(window) {
            self.game_menu = None;
            return None;
        }
        let colors = Palette::read(cx);
        let tokens = Tokens::read(cx);
        let mut panel = div()
            .id("game-menu")
            .role(Role::Menu)
            .aria_label("Game actions")
            .key_context("PopupMenu")
            .track_focus(&m.focus)
            .occlude()
            .w(px(300.))
            .flex()
            .flex_col()
            .p(px(6.))
            .rounded(px(12.))
            .bg(Surface::Popover.fill(cx, self.material_active))
            .border_1()
            .border_color(tokens.border)
            .shadow_lg()
            .capture_key_down(cx.listener(Self::game_menu_key))
            .on_mouse_down_out(
                cx.listener(|this, event: &gpui_kit::MouseDownEvent, window, cx| {
                    this.dismiss_game_menu(window, cx);
                    // The next game's trigger handles the same right press in the bubble phase.
                    if event.button != MouseButton::Right {
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }),
            )
            .child(div().p_2().child(self.game_summary(&m.id, cx)));
        for (i, Item(action, icon, label, hint, enabled)) in
            self.menu_items(m).into_iter().enumerate()
        {
            if i == 0 || i == 3 {
                panel = panel.child(div().h(px(1.)).my_1().bg(tokens.border));
            }
            let active = i == m.index;
            let reason = match action {
                Clear | Refresh if self.workspace.is_none() => {
                    "Artwork changes require the desktop library."
                }
                Refresh if self.settings.offline_artwork => {
                    "Enable online artwork in Settings to refresh."
                }
                Unlink => "This game has no linked copy.",
                Link if self.library.copies.link_for(m.id.as_str()).is_some() => {
                    "Unlink the existing copy first."
                }
                Link => "No other store copy is available.",
                Toggle => "Refresh the library to verify Steam status.",
                _ => "Choose a Steam profile first.",
            };
            panel = panel.child(
                div()
                    .id(("game-command", i))
                    .role(Role::MenuItem)
                    .aria_label(label)
                    .aria_keyshortcuts(hint)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(34.))
                    .rounded(px(7.))
                    .text_size(px(13.))
                    .when(!enabled, |row| {
                        crate::desktop::tooltips::hover_hint(
                            row.text_color(colors.muted).aria_description(reason),
                            reason,
                        )
                    })
                    .when(enabled, |row| {
                        row.cursor_pointer()
                            .when(active, |row| {
                                row.bg(tokens.selected).aria_active_descendant()
                            })
                            .hover(move |s| s.bg(tokens.hover))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.run_menu_item(action, window, cx)
                            }))
                    })
                    .child(Icon::new(icon).size(px(16.)))
                    .child(div().flex_1().child(label))
                    .child(
                        div()
                            .text_color(colors.muted)
                            .text_size(px(12.))
                            .child(hint),
                    )
                    .when(matches!(action, Artwork | Stores), |row| {
                        row.child(Icon::new(IconName::ChevronRight).size(px(14.)))
                    }),
            );
        }
        Some(
            deferred(
                anchored()
                    .position(m.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}
